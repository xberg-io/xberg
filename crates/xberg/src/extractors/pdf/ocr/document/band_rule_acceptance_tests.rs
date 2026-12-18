//! Acceptance cases of the band-twin rule of a margin-only page that goes to OCR. A native band row is
//! plain text: every character of it is source evidence. An OCR row is Markdown: paired emphasis, a
//! heading marker, cell delimiters and backslash escapes are formatting. Each case declares how its OCR
//! row was made from its native row, and the expected output follows from that declaration alone.

use super::{
    PlainOcrRows, RowPairing, band_lines_to_put_first, lacks_only_marks, markdown_text_key, pair_layer_rows,
    reads_end_marks_as_letters, text_with_layer_first,
};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";

/// How the OCR row of a case differs from its native row.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Class {
    /// The rows key alike as lines (`line_key` drops the cell delimiter): the OCR row holds the native row.
    Equal,
    /// Only Markdown formatting differs: the OCR row reads every character of the native row.
    Format,
    /// The native row holds a literal character that the OCR row lacks.
    NativeExtra,
    /// The OCR row holds a literal character, on a number token, that the native row lacks.
    OcrExtra,
}

/// The block that holds the OCR row in the structured read of the page.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// No structured read: every OCR row is plain.
    Plain,
    /// A plain OCR paragraph element.
    Paragraph,
    /// An OCR heading element: a block of its own.
    Heading,
}

struct Case {
    native: String,
    ocr: String,
    class: Class,
}

/// Rows of two unrelated kinds of document: a report's running header and a book's page foot.
fn cases() -> Vec<Case> {
    let mut out = Vec::new();
    for p in ["Quarterly Review 2025", "Page 12 of 40"] {
        let (first, rest) = p.split_once(' ').expect("two words");
        let mut push = |native: String, ocr: String, class: Class| {
            if native != ocr {
                out.push(Case { native, ocr, class });
            }
        };
        for ocr in [
            format!("**{p}**"),
            format!("*{p}*"),
            format!("_{p}_"),
            format!("__{p}__"),
            format!("***{p}***"),
            format!("# {p}"),
            format!("**{first}** {rest}"),
        ] {
            push(p.to_string(), ocr, Class::Format);
        }
        push(p.to_string(), format!("| {p} |"), Class::Equal);
        push(format!("{p}*"), format!("{p}\\*"), Class::Format);
        push(format!("{p}*"), format!("**{p}\\***"), Class::Format);
        for native in [
            format!("{p}*"),
            format!("{p}."),
            format!("{p}_"),
            format!("*{p}"),
            format!("**{p}**"),
            format!("{p} *"),
        ] {
            for ocr in [p.to_string(), format!("**{p}**")] {
                push(native.clone(), ocr, Class::NativeExtra);
            }
        }
        for ocr in [format!("{p}*"), format!("{p}."), format!("{p}\\*"), format!("{p}_")] {
            push(p.to_string(), ocr, Class::OcrExtra);
        }
    }
    out
}

/// The oracle: how many output lines equal the native row and the OCR row, for `k` copies of each.
/// A plain OCR row leaves only when it adds nothing to the native row; a heading holds the native row
/// only when it reads every character of it.
fn expected(class: Class, kind: Kind, k: usize) -> (usize, usize) {
    match (class, kind) {
        (Class::Equal, _) | (Class::Format, Kind::Heading) => (0, k),
        (Class::Format | Class::NativeExtra, Kind::Plain | Kind::Paragraph) => (k, 0),
        (Class::NativeExtra, Kind::Heading) | (Class::OcrExtra, _) => (k, k),
    }
}

fn structured(rows: &[&str], kind: Kind) -> InternalDocument {
    let element_kind = match kind {
        Kind::Heading => ElementKind::Heading { level: 1 },
        _ => ElementKind::Paragraph,
    };
    let mut doc = InternalDocument::new("pdf");
    for (row, element_kind) in rows
        .iter()
        .map(|row| (*row, element_kind))
        .chain([(BODY, ElementKind::Paragraph)])
    {
        let mut element = InternalElement::text(element_kind, row, 0);
        element.page = Some(1);
        doc.push_element(element);
    }
    doc
}

/// The page text with the band rows put first, for native rows `layer` and OCR rows `ocr`.
fn page_text(layer: &[&str], ocr: &[&str], kind: Kind) -> String {
    let layer = layer.join("\n");
    let read = format!("{}\n{BODY}", ocr.join("\n"));
    let doc = structured(ocr, kind);
    let plain = match kind {
        Kind::Plain => PlainOcrRows::every(),
        _ => PlainOcrRows::of_page(Some(&doc), Some(1)),
    };
    let first = band_lines_to_put_first(&layer, &read, plain);
    first.map_or_else(|| read.clone(), |first| text_with_layer_first(&read, &first))
}

fn lines_equal(text: &str, row: &str) -> usize {
    text.lines().filter(|line| line.trim() == row).count()
}

/// The kinds whose OCR rows are plain: a paragraph element is known as plain OCR text only with `pdf`.
fn plain_kinds() -> Vec<Kind> {
    let mut kinds = vec![Kind::Plain];
    if cfg!(feature = "pdf") {
        kinds.push(Kind::Paragraph);
    }
    kinds
}

#[test]
fn bandacc_every_generated_case_matches_the_rule() {
    let mut kinds = plain_kinds();
    kinds.push(Kind::Heading);
    let (mut rows, mut red) = (0, 0);
    for (index, case) in cases().iter().enumerate() {
        for &kind in &kinds {
            for k in [1, 2] {
                let text = page_text(&vec![case.native.as_str(); k], &vec![case.ocr.as_str(); k], kind);
                let got = (lines_equal(&text, &case.native), lines_equal(&text, &case.ocr));
                let want = expected(case.class, kind, k);
                let body = text.contains("committee met") && text.contains("new shelving");
                let verdict = if got == want && body { "GREEN" } else { "RED" };
                rows += 1;
                if verdict == "RED" {
                    red += 1;
                }
                println!(
                    "BANDACC case={index} kind={kind:?} k={k} class={:?} native={:?} ocr={:?} {}",
                    case.class,
                    case.native,
                    case.ocr,
                    format_args!("got={got:?} want={want:?} body={body} {verdict}")
                );
            }
        }
    }
    println!("BANDACC-SUMMARY rows={rows} red={red}");
    assert!(rows > 0, "no case ran");
    assert_eq!(red, 0, "{red} of {rows} rows red");
}

#[test]
fn bandacc_point1_a_native_footnote_marker_stays_beside_a_heading_that_lacks_it() {
    let text = page_text(&["Total 500*"], &["Total 500"], Kind::Heading);
    assert_eq!(
        lines_equal(&text, "Total 500*"),
        1,
        "the native row keeps its marker: {text:?}"
    );
    assert_eq!(lines_equal(&text, "Total 500"), 1, "the heading stays: {text:?}");
}

#[test]
fn bandacc_point2_two_repeated_native_rows_pair_with_two_repeated_formatted_rows() {
    for kind in plain_kinds() {
        let text = page_text(&["Page 7", "Page 7"], &["**Page 7**", "**Page 7**"], kind);
        assert_eq!(lines_equal(&text, "Page 7"), 2, "{kind:?}: {text:?}");
        assert_eq!(
            lines_equal(&text, "**Page 7**"),
            0,
            "{kind:?}: both twins leave: {text:?}"
        );
    }
}

#[test]
fn bandacc_point2_a_misread_and_a_formatted_twin_of_two_repeated_rows_both_leave() {
    let text = page_text(&["Total 7", "Total 7"], &["Total: 7", "**Total 7**"], Kind::Plain);
    assert_eq!(lines_equal(&text, "Total 7"), 2, "{text:?}");
    assert_eq!(lines_equal(&text, "Total: 7"), 0, "{text:?}");
    assert_eq!(lines_equal(&text, "**Total 7**"), 0, "{text:?}");
}

#[test]
fn bandacc_point2_an_equal_row_and_a_formatted_twin_of_two_repeated_rows() {
    let text = page_text(&["Total 7", "Total 7"], &["Total 7", "**Total 7**"], Kind::Plain);
    assert_eq!(lines_equal(&text, "Total 7"), 2, "{text:?}");
    assert_eq!(lines_equal(&text, "**Total 7**"), 0, "{text:?}");
}

#[test]
fn bandacc_note_a_twin_that_lacks_the_native_trailing_period() {
    let plain = page_text(&["Quarterly Review 2025."], &["Quarterly Review 2025"], Kind::Plain);
    assert_eq!(lines_equal(&plain, "Quarterly Review 2025."), 1, "{plain:?}");
    assert_eq!(
        lines_equal(&plain, "Quarterly Review 2025"),
        0,
        "the OCR twin leaves: {plain:?}"
    );
    let heading = page_text(&["Quarterly Review 2025."], &["Quarterly Review 2025"], Kind::Heading);
    assert_eq!(lines_equal(&heading, "Quarterly Review 2025."), 1, "{heading:?}");
    assert_eq!(lines_equal(&heading, "Quarterly Review 2025"), 1, "{heading:?}");
}

#[test]
fn bandacc_note_an_ocr_row_that_adds_a_trailing_period_stays() {
    let text = page_text(&["Quarterly Review 2025"], &["Quarterly Review 2025."], Kind::Plain);
    assert_eq!(lines_equal(&text, "Quarterly Review 2025"), 1, "{text:?}");
    assert_eq!(lines_equal(&text, "Quarterly Review 2025."), 1, "{text:?}");
}

#[test]
fn bandacc_a_mark_inside_or_before_a_number_keeps_the_ocr_row_that_lacks_it() {
    for (native, read) in [
        ("Rev 1.2", "Rev 12"),
        ("Total -500", "Total 500"),
        ("Cost $5", "Cost 5"),
        ("Count 1,000", "Count 1000"),
        ("3.5 kg", "35 kg"),
        ("Pages 1-2", "Pages 12"),
    ] {
        let text = page_text(&[native], &[read], Kind::Plain);
        assert_eq!(lines_equal(&text, native), 1, "{text:?}");
        assert_eq!(lines_equal(&text, read), 1, "the OCR row {read:?} stays: {text:?}");
    }
}

#[test]
fn bandacc_a_mark_after_a_number_is_lacking_and_its_ocr_twin_leaves() {
    for (native, read) in [
        ("Total 500*", "Total 500"),
        ("Page 7.", "Page 7"),
        ("Total 500_", "Total 500"),
    ] {
        let text = page_text(&[native], &[read], Kind::Plain);
        assert_eq!(lines_equal(&text, native), 1, "{text:?}");
        assert_eq!(lines_equal(&text, read), 0, "the OCR twin {read:?} leaves: {text:?}");
    }
}

#[test]
fn bandacc_a_row_with_another_markdown_construct_keeps_every_character() {
    for row in ["[Scope](x)", "- Scope", "> Scope", "`Scope`"] {
        assert_eq!(markdown_text_key(row), row, "{row:?}");
    }
    assert_eq!(markdown_text_key("## **Scope**"), "Scope");
}

#[test]
fn bandacc_a_lacking_read_keeps_every_letter_and_digit_of_the_native_row() {
    assert!(lacks_only_marks("Total 500", "Total 500*"));
    assert!(
        !lacks_only_marks("Total", "Total 500"),
        "a read without the number lacks a digit"
    );
    assert!(
        !lacks_only_marks("Totals 500", "Total 500*"),
        "a read with a letter more is no lacking read"
    );
    assert!(
        !lacks_only_marks("**", "***"),
        "a read of marks alone has no letter to pair by"
    );
    assert!(!lacks_only_marks("", "***"));
}

/// The structured page drops each OCR row that the band rule paired, one for one, at its own line:
/// two equal OCR rows that pair with two equal native rows both leave, and a third equal OCR row,
/// with no native row to pair with, stays.
#[cfg(feature = "pdf")]
#[test]
fn bandacc_each_paired_ocr_row_leaves_the_structured_page_one_for_one() {
    for (copies, left) in [(2, 0), (3, 1)] {
        let rows = vec!["Page 7"; copies];
        let mut doc = structured(&rows, Kind::Paragraph);
        let mut text = format!("{}\n{BODY}", rows.join("\n"));
        let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
        let first = band_lines_to_put_first("Page 7.\nPage 7.", &text, plain).expect("the native rows go first");
        super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
        let in_doc = doc
            .elements
            .iter()
            .filter(|element| element.text.trim() == "Page 7")
            .count();
        assert_eq!(lines_equal(&text, "Page 7."), 2, "both native rows print: {text:?}");
        assert_eq!(lines_equal(&text, "Page 7"), left, "{copies} OCR rows: {text:?}");
        assert_eq!(
            in_doc, left,
            "{copies} OCR rows in the structured page: {:?}",
            doc.elements
        );
    }
}

/// When the structured page holds a row more often than the OCR text, no structured line can be told
/// to stand for a given OCR row: every OCR row stays, in the text and in the structured page.
#[cfg(feature = "pdf")]
#[test]
fn bandacc_a_structured_page_with_more_equal_rows_than_the_ocr_text_keeps_every_ocr_row() {
    for (reads, lines) in [(1, 2), (2, 3)] {
        let mut doc = structured(&vec!["Page 7"; lines], Kind::Paragraph);
        let mut text = format!("{}\n{BODY}", vec!["Page 7"; reads].join("\n"));
        let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
        let first = band_lines_to_put_first("Page 7.\nPage 7.", &text, plain).expect("the native rows go first");
        assert_eq!(
            first.misread_ocr_rows.len(),
            reads,
            "each OCR row pairs with a native row"
        );
        super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
        let in_doc = doc
            .elements
            .iter()
            .filter(|element| element.text.trim() == "Page 7")
            .count();
        assert_eq!(lines_equal(&text, "Page 7."), 2, "both native rows print: {text:?}");
        assert_eq!(lines_equal(&text, "Page 7"), reads, "{reads} OCR rows stay: {text:?}");
        assert_eq!(in_doc, lines, "{lines} structured rows stay: {:?}", doc.elements);
    }
}

/// A structured page whose table, and optionally one element, hold lines of the paired OCR row.
#[cfg(feature = "pdf")]
fn structured_with_cell(rows: &[&str]) -> InternalDocument {
    let mut doc = structured(rows, Kind::Paragraph);
    doc.tables.push(crate::types::Table {
        cells: vec![vec!["Page 7".to_string()]],
        markdown: "| Page 7 |".to_string(),
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    });
    doc
}

/// The decision reads the OCR row as plain text, and a later pass takes its element line out, so only
/// a table cell of the structured page holds it. The OCR text holds it once and the table still shows
/// it, so the OCR row stays in the text.
#[cfg(feature = "pdf")]
#[test]
fn bandacc_an_ocr_row_that_only_a_table_cell_holds_stays() {
    let plain = PlainOcrRows::of_page(Some(&structured(&["Page 7"], Kind::Paragraph)), Some(1));
    let mut doc = structured_with_cell(&[]);
    let mut text = format!("Page 7\n{BODY}");
    let first = band_lines_to_put_first("Page 7.", &text, plain).expect("the native row goes first");
    assert_eq!(first.misread_ocr_rows.len(), 1, "the OCR row pairs with the native row");
    super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
    assert_eq!(lines_equal(&text, "Page 7."), 1, "the native row prints: {text:?}");
    assert_eq!(lines_equal(&text, "Page 7"), 1, "the OCR row stays: {text:?}");
    assert_eq!(doc.tables[0].cells, vec![vec!["Page 7".to_string()]]);
}

/// The OCR text holds the row twice, one element line and one table cell hold it: the structured
/// page holds it as often as the text, so the paired OCR row leaves at its element line and the
/// table keeps its cell.
#[cfg(feature = "pdf")]
#[test]
fn bandacc_an_element_line_and_a_table_cell_of_the_row_take_its_twin_out_at_the_element() {
    let mut doc = structured_with_cell(&["Page 7"]);
    let mut text = format!("Page 7\n{BODY}\nPage 7");
    let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
    let first = band_lines_to_put_first("Page 7.", &text, plain).expect("the native row goes first");
    assert_eq!(first.misread_ocr_rows.len(), 1, "one OCR row pairs with the native row");
    super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
    let in_doc = doc
        .elements
        .iter()
        .filter(|element| element.text.trim() == "Page 7")
        .count();
    assert_eq!(lines_equal(&text, "Page 7."), 1, "the native row prints: {text:?}");
    assert_eq!(
        lines_equal(&text, "Page 7"),
        1,
        "the twin leaves, the table row stays: {text:?}"
    );
    assert_eq!(in_doc, 0, "the twin leaves the elements: {:?}", doc.elements);
    assert_eq!(doc.tables[0].cells, vec![vec!["Page 7".to_string()]]);
}

/// Paired emphasis around a number in the native row is formatting, so a bold or italic number pairs
/// with its plain OCR twin, and the twin leaves. A code span is no emphasis: its backtick stands
/// before the digit, as `$` does in `$5`, and the OCR row stays.
#[test]
fn bandacc_a_bold_or_italic_number_pairs_with_its_plain_twin_and_a_code_span_number_does_not() {
    for kind in plain_kinds() {
        for (native, left) in [
            ("Total **500**", 0),
            ("Total __500__", 0),
            ("Total *500*", 0),
            ("Total _500_", 0),
            ("Total ***500***", 0),
            ("Total `500`", 1),
        ] {
            let text = page_text(&[native], &["Total 500"], kind);
            assert_eq!(lines_equal(&text, native), 1, "{kind:?} {native:?}: {text:?}");
            assert_eq!(lines_equal(&text, "Total 500"), left, "{kind:?} {native:?}: {text:?}");
        }
    }
    assert!(
        !lacks_only_marks("Total 532", "Total 5*3*2"),
        "a star between digits is no emphasis of a number"
    );
}

/// A misread band row with the key of `row` on `page`, for the count of its lines in the structured page.
#[cfg(feature = "pdf")]
fn count_row(page: Option<u32>, row: &str) -> super::MisreadOcrRow {
    super::MisreadOcrRow {
        page,
        line: Some(0),
        bbox: None,
        key: super::line_key(row),
        native_key: super::line_key("Page 7."),
    }
}

/// A structured page with paragraph elements and tables, each given with its page.
#[cfg(feature = "pdf")]
fn count_doc(elements: &[(u32, &str)], tables: &[(u32, &[&[&str]])]) -> InternalDocument {
    let mut doc = InternalDocument::new("pdf");
    for &(page, text) in elements {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
        element.page = Some(page);
        doc.push_element(element);
    }
    for &(page, rows) in tables {
        doc.tables.push(crate::types::Table {
            cells: rows
                .iter()
                .map(|row| row.iter().map(|cell| (*cell).to_string()).collect())
                .collect(),
            page_number: page,
            bounding_box: None,
            ..Default::default()
        });
    }
    doc
}

/// A line counts only when its key equals the row's key: a line that holds the row and more is
/// another row.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_a_line_counts_only_when_its_key_equals_the_row_key() {
    let doc = count_doc(&[(1, "Page 7"), (1, "Page 7 of 9")], &[]);
    assert_eq!(rows_in(&doc, Some(1), &count_row(Some(1), "Page 7")), 1);
}

/// The page the caller names wins over the page the row was matched on; with no page named, the
/// row's page decides.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_the_named_page_wins_over_the_row_page() {
    let doc = count_doc(&[(1, "Page 7"), (2, "Page 7"), (2, "Page 7")], &[]);
    let row = count_row(Some(1), "Page 7");
    assert_eq!(rows_in(&doc, Some(2), &row), 2, "the named page 2 counts");
    assert_eq!(rows_in(&doc, None, &row), 1, "the row's page 1 counts");
}

/// Only the elements of the page count.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_only_elements_of_the_page_count() {
    let doc = count_doc(&[(1, "Page 7"), (2, "Page 7")], &[]);
    assert_eq!(rows_in(&doc, Some(1), &count_row(Some(1), "Page 7")), 1);
}

/// Only the tables of the page count.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_only_tables_of_the_page_count() {
    let doc = count_doc(&[], &[(1, &[&["Page 7"]]), (2, &[&["Page 7"]])]);
    assert_eq!(rows_in(&doc, Some(1), &count_row(Some(1), "Page 7")), 1);
}

/// Every row of a table counts, not only the first.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_a_cell_in_a_later_table_row_counts() {
    let doc = count_doc(&[], &[(1, &[&["Total"], &["Page 7"]])]);
    assert_eq!(rows_in(&doc, Some(1), &count_row(Some(1), "Page 7")), 1);
}

/// A table cell that holds the row counts once.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_a_cell_counts_once() {
    let doc = count_doc(&[(1, "Page 7")], &[(1, &[&["Page 7"]])]);
    assert_eq!(rows_in(&doc, Some(1), &count_row(Some(1), "Page 7")), 2);
}

/// The page text of a native row with a literal pipe against an OCR row that lacks the pipe: the OCR
/// row is no cell row, so the pipe is content that only the native row holds.
#[test]
fn bandpipe_a_literal_native_pipe_that_the_ocr_row_lacks_stays_in_the_text() {
    for kind in plain_kinds() {
        let text = page_text(&["Region | Status"], &["Region Status"], kind);
        assert_eq!(lines_equal(&text, "Region | Status"), 1, "{kind:?}: {text:?}");
        assert_eq!(
            lines_equal(&text, "Region Status"),
            0,
            "{kind:?}: the twin leaves: {text:?}"
        );
    }
    let text = page_text(&["Region | Status"], &["# Region Status"], Kind::Heading);
    assert_eq!(lines_equal(&text, "Region | Status"), 1, "{text:?}");
    assert_eq!(lines_equal(&text, "# Region Status"), 1, "the heading stays: {text:?}");
}

/// A native row with a pipe and an OCR row that holds a pipe are one row: the OCR row is the table row
/// that reads the native cells, or a heading that holds the pipe itself.
#[test]
fn bandpipe_an_ocr_row_that_holds_a_pipe_still_covers_the_native_row() {
    for kind in plain_kinds() {
        let text = page_text(&["Region | Status"], &["| Region | Status |"], kind);
        assert_eq!(lines_equal(&text, "Region | Status"), 0, "{kind:?}: {text:?}");
        assert_eq!(lines_equal(&text, "| Region | Status |"), 1, "{kind:?}: {text:?}");
    }
    let text = page_text(&["Region | Status"], &["# Region | Status"], Kind::Heading);
    assert_eq!(lines_equal(&text, "Region | Status"), 0, "{text:?}");
    assert_eq!(lines_equal(&text, "# Region | Status"), 1, "{text:?}");
}

/// The outer pipes of an OCR table row are cell delimiters, not content: a native row with a pipe
/// inside it is no read of `| Region Status |`, and the native row prints.
#[test]
fn bandpipe_the_outer_pipes_of_an_ocr_table_row_are_no_literal_pipe_of_the_native_row() {
    for kind in plain_kinds() {
        let text = page_text(&["Region | Status"], &["| Region Status |"], kind);
        assert_eq!(lines_equal(&text, "Region | Status"), 1, "{kind:?}: {text:?}");
    }
}

/// An OCR table row that reads a pipe inside a cell, as `\|`, holds the native pipe.
#[test]
fn bandpipe_an_escaped_pipe_inside_an_ocr_table_cell_holds_the_native_pipe() {
    let text = page_text(&["Region | Status"], &["| Region \\| Status |"], Kind::Plain);
    assert_eq!(lines_equal(&text, "Region | Status"), 0, "{text:?}");
}

/// The OCR text holds a table row of the native row's key before a bold twin of it. The table row
/// does not take the native row by equal keys: the twin pairs with it and leaves, the table row stays.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_an_equal_table_row_does_not_take_the_native_row_before_its_formatted_twin() {
    let text = page_text(&["Page 7"], &["| Page 7 |", "**Page 7**"], Kind::Paragraph);
    assert_eq!(lines_equal(&text, "Page 7"), 1, "the native row prints: {text:?}");
    assert_eq!(lines_equal(&text, "| Page 7 |"), 1, "the table row stays: {text:?}");
    assert_eq!(lines_equal(&text, "**Page 7**"), 0, "the twin leaves: {text:?}");
}

/// A minus sign before a currency sign belongs to the number: a read without it is no lacking read.
#[test]
fn bandacc_a_sign_before_a_currency_prefix_is_content_of_the_number() {
    assert!(!lacks_only_marks("$5", "-$5"));
    assert!(!lacks_only_marks("Total $5", "Total -$5"));
    for sign in ['-', '+', '\u{2212}', '\u{2013}'] {
        assert!(
            !lacks_only_marks("$5", &format!("{sign}$5")),
            "the sign {sign:?} before a currency sign belongs to the number"
        );
    }
    for currency in [
        '$', '\u{20ac}', '\u{a3}', '\u{a5}', '\u{20b9}', '\u{20a9}', '\u{20bd}', '\u{20ba}', '\u{20aa}', '\u{20ab}',
        '\u{20a6}', '\u{20b1}', '\u{e3f}',
    ] {
        assert!(
            !lacks_only_marks(&format!("{currency}5"), &format!("-{currency}5")),
            "the sign before the currency sign {currency:?} belongs to the number"
        );
    }
    assert!(
        lacks_only_marks("Total $5", "Total $5*"),
        "a mark after the number is lacking"
    );
    assert!(
        lacks_only_marks("Total $5", "Total - $5"),
        "a spaced dash is no sign of the number"
    );
    assert!(
        lacks_only_marks("$5", "*$5"),
        "a mark that is no sign stays a lacking mark"
    );
}

/// A sign before a decimal separator and a digit belongs to the number, as before a digit: a read
/// without it is no lacking read. A separator with no digit after it is a mark.
#[test]
fn bandacc_a_sign_before_a_decimal_without_a_leading_zero_is_content_of_the_number() {
    for sign in ['-', '+', '\u{2212}', '\u{2013}'] {
        for separator in ['.', ','] {
            assert!(
                !lacks_only_marks(&format!("Total {separator}5"), &format!("Total {sign}{separator}5")),
                "the sign {sign:?} before {separator:?}5 belongs to the number"
            );
        }
    }
    assert!(
        !lacks_only_marks("$.5", "-$.5"),
        "the sign before a currency sign and a decimal"
    );
    for separator in ['.', ','] {
        assert!(
            lacks_only_marks(&format!("Total {separator}"), &format!("Total -{separator}")),
            "a separator with no digit after it is no number"
        );
        assert!(
            lacks_only_marks(&format!("Total {separator}5"), &format!("Total {separator}5*")),
            "a mark after the decimal is lacking"
        );
    }
}

/// A separator opens a number only when a digit follows it. Inside a row, a sign before a separator and
/// a space is a mark that the OCR row may lack.
#[test]
fn bandacc_a_sign_before_a_separator_and_a_space_is_a_mark_of_the_row() {
    for sign in ['-', '+'] {
        for separator in ['.', ','] {
            assert!(
                lacks_only_marks(&format!("A {separator} B"), &format!("A {sign}{separator} B")),
                "the sign {sign:?} before {separator:?} and a space is lacking"
            );
        }
    }
}

/// With no band rule (`band` is `None`), a native row takes the first OCR row of its key, whatever the
/// pipe state of the two: the pairs are the same as before the pipe pass.
#[test]
fn bandpipe_off_the_band_rule_a_row_takes_the_first_ocr_row_of_its_key() {
    let paired = pair_layer_rows("Region Status\nRegion | Status", "Region | Status\nRegion Status", None);
    assert_eq!(
        paired.pairs,
        vec![Some((0, RowPairing::Equal)), Some((1, RowPairing::Equal))],
        "each row takes the OCR row in OCR order"
    );
}

/// A row that the literal pass paired is not paired again by the second pass: the OCR row that no row
/// took stays unused.
#[test]
fn bandpipe_a_paired_row_takes_no_second_ocr_row() {
    let paired = pair_layer_rows("Region Status", "Region Status\nRegion Status", Some(false));
    assert_eq!(
        paired.pairs,
        vec![Some((0, RowPairing::Equal))],
        "the row keeps its first OCR row"
    );
}

/// On a band page, a native row with a pipe takes the OCR row with a pipe, and a native row without a
/// pipe takes the OCR row without one.
#[test]
fn bandpipe_on_a_band_page_each_row_takes_the_ocr_row_with_its_own_pipe_state() {
    let paired = pair_layer_rows(
        "Region Status\nRegion | Status",
        "Region | Status\nRegion Status",
        Some(false),
    );
    assert_eq!(
        paired.pairs,
        vec![Some((1, RowPairing::Equal)), Some((0, RowPairing::Equal))],
        "the row without a pipe takes the OCR row without one"
    );
}

/// On the page, a native row with a signed decimal and the OCR row without the sign both print.
#[test]
fn bandacc_a_signed_decimal_row_and_its_unsigned_ocr_row_both_print() {
    for kind in plain_kinds() {
        for (native, ocr) in [("Total \u{2212}.5", "Total .5"), ("Total -,5", "Total ,5")] {
            let text = page_text(&[native], &[ocr], kind);
            assert_eq!(lines_equal(&text, native), 1, "{kind:?} {native:?}: {text:?}");
            assert_eq!(lines_equal(&text, ocr), 1, "{kind:?} {ocr:?}: {text:?}");
        }
    }
}

/// Native rows `Region Status` and `Region | Status` read the same words, one with a pipe and one
/// without. Each takes the OCR row that has its own pipe, whatever order the OCR rows come in.
#[test]
fn bandpipe_a_native_row_without_a_pipe_leaves_the_piped_ocr_row_to_the_native_row_with_one() {
    let piped = "Region | Status";
    let plain = "Region Status";
    for kind in plain_kinds() {
        for native in [[plain, piped], [piped, plain]] {
            for ocr in [[plain, piped], [piped, plain]] {
                let text = page_text(&native, &ocr, kind);
                assert_eq!(lines_equal(&text, piped), 1, "{kind:?} {native:?} {ocr:?}: {text:?}");
                assert_eq!(lines_equal(&text, plain), 1, "{kind:?} {native:?} {ocr:?}: {text:?}");
            }
        }
    }
}

/// A native row with a pipe and a lone OCR row without one: the OCR row is the missing-pipe twin, so
/// it leaves and the native row prints. A native row without a pipe and a lone OCR row with one: the
/// OCR row holds the native row, so the native row does not print again.
#[test]
fn bandpipe_a_lone_twin_of_either_kind_still_pairs() {
    for kind in plain_kinds() {
        let text = page_text(&["Region | Status"], &["Region Status"], kind);
        assert_eq!(lines_equal(&text, "Region | Status"), 1, "{kind:?}: {text:?}");
        assert_eq!(lines_equal(&text, "Region Status"), 0, "{kind:?}: {text:?}");
        let text = page_text(&["Region Status"], &["Region | Status"], kind);
        assert_eq!(lines_equal(&text, "Region Status"), 0, "{kind:?}: {text:?}");
        assert_eq!(lines_equal(&text, "Region | Status"), 1, "{kind:?}: {text:?}");
    }
}

/// A native row without a pipe keeps its pairing with an OCR table row, as before.
#[test]
fn bandpipe_a_native_row_without_a_pipe_still_pairs_with_an_ocr_table_row() {
    let text = page_text(&["Region Status"], &["| Region Status |"], Kind::Plain);
    assert_eq!(lines_equal(&text, "Region Status"), 0, "{text:?}");
    assert_eq!(lines_equal(&text, "| Region Status |"), 1, "{text:?}");
}

/// The OCR text holds a table row of the native row's key before the plain paragraph of that key. The
/// paragraph is the plain row, so it is the twin that leaves, in the text and in the structured page:
/// the table row stays beside the native row, and the table keeps its cell.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_a_table_row_before_the_paragraph_is_not_the_twin_that_leaves() {
    let mut doc = structured_with_cell(&["Page 7"]);
    let mut text = format!("| Page 7 |\n{BODY}\nPage 7");
    let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
    let first = band_lines_to_put_first("Page 7.", &text, plain).expect("the native row goes first");
    assert_eq!(first.misread_ocr_rows.len(), 1, "one OCR row pairs with the native row");
    super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
    let in_doc = doc
        .elements
        .iter()
        .filter(|element| element.text.trim() == "Page 7")
        .count();
    assert_eq!(lines_equal(&text, "Page 7."), 1, "the native row prints: {text:?}");
    assert_eq!(lines_equal(&text, "| Page 7 |"), 1, "the table row stays: {text:?}");
    assert_eq!(lines_equal(&text, "Page 7"), 0, "the paragraph twin leaves: {text:?}");
    assert_eq!(in_doc, 0, "the twin leaves the elements: {:?}", doc.elements);
    assert_eq!(doc.tables[0].cells, vec![vec!["Page 7".to_string()]]);
}

/// The same page with the paragraph before the table row: the paragraph is the twin that leaves.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_a_paragraph_before_the_table_row_is_the_twin_that_leaves() {
    let mut doc = structured_with_cell(&["Page 7"]);
    let mut text = format!("Page 7\n{BODY}\n| Page 7 |");
    let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
    let first = band_lines_to_put_first("Page 7.", &text, plain).expect("the native row goes first");
    super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
    assert_eq!(lines_equal(&text, "Page 7."), 1, "the native row prints: {text:?}");
    assert_eq!(lines_equal(&text, "| Page 7 |"), 1, "the table row stays: {text:?}");
    assert_eq!(lines_equal(&text, "Page 7"), 0, "the paragraph twin leaves: {text:?}");
    assert!(doc.elements.iter().all(|element| element.text.trim() != "Page 7"));
    assert_eq!(doc.tables[0].cells, vec![vec!["Page 7".to_string()]]);
}

/// A page whose structured read is missing has no table to protect: every OCR row is plain, as before.
#[test]
fn bandtable_a_table_row_without_a_structured_page_is_a_plain_row() {
    let text = page_text(&["Page 7."], &["| Page 7 |"], Kind::Plain);
    assert_eq!(lines_equal(&text, "Page 7."), 1, "{text:?}");
    assert_eq!(lines_equal(&text, "| Page 7 |"), 0, "{text:?}");
}

/// A plain OCR paragraph that opens with a literal pipe is no table row: on a structured page it still
/// pairs with the native row that adds a period, and the native row replaces it.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_a_plain_paragraph_with_a_leading_pipe_is_not_a_table_row() {
    let ocr = "| Quarterly planning committee report";
    let text = page_text(&["Quarterly planning committee report."], &[ocr], Kind::Paragraph);
    assert_eq!(
        lines_equal(&text, "Quarterly planning committee report."),
        1,
        "{text:?}"
    );
    assert_eq!(lines_equal(&text, ocr), 0, "the paragraph pairs and leaves: {text:?}");
}

/// A plain OCR paragraph that only ends with a pipe is no table row either: on a structured page it
/// pairs with the native row that adds a period, and the native row replaces it.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_a_plain_paragraph_with_a_trailing_pipe_is_not_a_table_row() {
    let ocr = "Quarterly planning committee report |";
    let text = page_text(&["Quarterly planning committee report."], &[ocr], Kind::Paragraph);
    assert_eq!(
        lines_equal(&text, "Quarterly planning committee report."),
        1,
        "{text:?}"
    );
    assert_eq!(lines_equal(&text, ocr), 0, "the paragraph pairs and leaves: {text:?}");
}

/// An OCR row that only ends with a pipe is no table row, so the whole row is the cell text: the pipe
/// of the native row `Item | Qty` is in it, and the OCR row covers the native row.
#[test]
fn bandtable_a_row_that_only_ends_with_a_pipe_holds_the_pipe_of_the_native_row() {
    for kind in plain_kinds() {
        let text = page_text(&["Item | Qty"], &["Item Qty |"], kind);
        assert_eq!(lines_equal(&text, "Item Qty |"), 1, "{kind:?}: {text:?}");
        assert_eq!(lines_equal(&text, "Item | Qty"), 0, "{kind:?}: {text:?}");
    }
}

/// An OCR table row never reads as a misread of a native row: the native row `Item | Qty` has no
/// literal pipe in `|Item Qty|`, so it prints, and the table row stays.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_a_table_row_is_never_a_misread_of_a_native_row() {
    let text = page_text(&["Item | Qty"], &["|Item Qty|"], Kind::Paragraph);
    assert_eq!(lines_equal(&text, "Item | Qty"), 1, "the native row prints: {text:?}");
    assert_eq!(lines_equal(&text, "|Item Qty|"), 1, "the table row stays: {text:?}");
}

/// A table row that reads the native row as Markdown text covers it: the native row is not printed
/// beside the table, and the table row stays.
#[cfg(feature = "pdf")]
#[test]
fn bandtable_a_formatted_table_row_covers_the_native_row_without_leaving() {
    let row = "| **Quarterly planning committee report** |";
    let mut doc = structured(&[], Kind::Paragraph);
    doc.tables.push(crate::types::Table {
        cells: vec![vec!["Quarterly planning committee report".to_string()]],
        markdown: row.to_string(),
        page_number: 1,
        bounding_box: None,
        ..Default::default()
    });
    let text = format!("{row}\n{BODY}");
    let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
    let first = band_lines_to_put_first("Quarterly planning committee report", &text, plain);
    let printed = first.map(|first| first.lines);
    assert!(printed.is_none(), "the table row covers the native row: {printed:?}");
}

/// One paired copy of a row per native row: the structured page is keyed once for all of them, not
/// once for each.
#[cfg(feature = "pdf")]
#[test]
fn bandcount_the_structured_page_is_keyed_once_for_all_paired_rows() {
    let copies = 20;
    let rows = vec!["Page 7"; copies];
    let mut doc = structured(&rows, Kind::Paragraph);
    let mut text = format!("{}\n{BODY}", rows.join("\n"));
    let plain = PlainOcrRows::of_page(Some(&doc), Some(1));
    let first = band_lines_to_put_first(&vec!["Page 7."; copies].join("\n"), &text, plain).expect("rows go first");
    let lines: usize = doc.elements.iter().map(|element| element.text.lines().count()).sum();
    super::STRUCTURED_LINES_KEYED.with(|keyed| keyed.set(0));
    super::finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
    let keyed = super::STRUCTURED_LINES_KEYED.with(std::cell::Cell::get);
    assert_eq!(lines_equal(&text, "Page 7"), 0, "every twin leaves: {text:?}");
    assert!(keyed <= lines, "{keyed} lines keyed for {lines} lines of the page");
}

/// A native row with no marker pattern has no OCR row to read it by a pattern, so the marker pass
/// compares nothing for it; a marked row compares each OCR row once.
#[test]
fn bandperf_native_rows_without_a_marker_pattern_compare_no_ocr_row() {
    let native: Vec<String> = (0..30).map(|n| format!("Unmatched native row {n}")).collect();
    let ocr: Vec<String> = (0..30).map(|n| format!("Other recognised row {n}")).collect();
    super::FREE_ROW_COMPARISONS.with(|calls| calls.set(0));
    let _ = super::layer_lines_absent_from_ocr(&native.join("\n"), &ocr.join("\n"));
    assert_eq!(super::FREE_ROW_COMPARISONS.with(std::cell::Cell::get), 0);
    let marked = format!(
        "yes {}",
        crate::extractors::pdf::unmapped_glyphs::LOST_SYMBOL_GLYPH_MARKER
    );
    let _ = super::layer_lines_absent_from_ocr(&marked, &ocr.join("\n"));
    assert_eq!(
        super::FREE_ROW_COMPARISONS.with(std::cell::Cell::get),
        ocr.len(),
        "the control: a marked row compares every OCR row"
    );
}

/// How many lines with the row's key the structured page holds on `page`.
#[cfg(feature = "pdf")]
fn rows_in(doc: &crate::types::internal::InternalDocument, page: Option<u32>, row: &super::MisreadOcrRow) -> usize {
    super::StructuredRowCounts::new(doc).count(page, row)
}

const FRAMED: &str = "************************* Running header of a sample page *************************";
const FRAMED_READ: &str = "AERIS IISA IOI IONO TE Running header ofa sample page FAIR IIIIOIIIIIO IOI IO IO ION";

/// An engine that reads the asterisks of a framed header as letters, and "of a" as "ofa", gives an OCR row
/// of the header words with a few letters at each end. The row is the twin of the native row.
#[test]
fn bandmarks_a_framed_header_read_with_letters_for_its_asterisks_pairs() {
    let read = |text: &str| markdown_text_key(&text.to_lowercase());
    let native = FRAMED.to_lowercase();
    assert!(reads_end_marks_as_letters(&read(FRAMED_READ), &native));
    let paired = pair_layer_rows(FRAMED, FRAMED_READ, Some(false));
    assert_eq!(paired.pairs, vec![Some((0, RowPairing::Lacking))]);
}

/// A word of real text beside the header, a digit, a letter count past the marks, or a side where the
/// native row holds no mark is no read of a mark: the OCR row stays.
#[test]
fn bandmarks_only_a_few_letters_where_the_native_row_holds_marks_read_a_mark() {
    assert!(reads_end_marks_as_letters("ab total 500 cd", "** total 500 **"));
    assert!(
        !reads_end_marks_as_letters("abc total 500", "** total 500"),
        "three letters on a side with two marks"
    );
    assert!(
        !reads_end_marks_as_letters("ab total 500 cd", "** total 500"),
        "letters after a native row without a mark there"
    );
    assert!(
        !reads_end_marks_as_letters("1 total 500", "** total 500"),
        "a digit is content"
    );
    assert!(
        !reads_end_marks_as_letters("a total 500 b", "total 500"),
        "a native row with no end mark"
    );
    assert!(
        !reads_end_marks_as_letters("total 500", "** total 500 **"),
        "no letters more is the lacking read"
    );
    assert!(!reads_end_marks_as_letters("ab total 600 cd", "** total 500 **"));
    assert!(!reads_end_marks_as_letters("ab", "***"));
}

/// Real words beside a long frame stay: a name or a title is short beside a run of marks that an engine
/// reads as most of the run. A date or a page number stays too.
#[test]
fn bandmarks_real_words_beside_a_framed_header_stay() {
    let header = "Running header of a sample page";
    for word in ["Chapter Two", "Smith", "2026", "Page 12"] {
        let paired = pair_layer_rows(FRAMED, &format!("{header} {word}"), Some(false));
        assert_eq!(
            paired.pairs,
            vec![None],
            "{word:?} after the header is no read of the marks"
        );
        let paired = pair_layer_rows(FRAMED, &format!("{word} {header}"), Some(false));
        assert_eq!(
            paired.pairs,
            vec![None],
            "{word:?} before the header is no read of the marks"
        );
    }
    // The macOS read of the same frame: both runs are most of the 25 marks.
    assert_eq!(
        pair_layer_rows(FRAMED, FRAMED_READ, Some(false)).pairs,
        vec![Some((0, RowPairing::Lacking))]
    );
}

/// The letters of the native row stay whole, in order and at the ends: a letter between native
/// characters is text, not a mark.
#[test]
fn bandmarks_an_extra_letter_inside_the_native_row_is_no_read_of_a_mark() {
    assert!(reads_end_marks_as_letters("xx total 500", "**** total 500"));
    assert!(!reads_end_marks_as_letters("xx to x tal 500", "**** total 500"));
    assert!(!reads_end_marks_as_letters("xx total x 500", "**** total 500"));
}

/// Each side has its own bound: letters after the row, where the native row holds no mark, are text even
/// when the native row holds marks at the other end and the total count fits.
#[test]
fn bandmarks_letters_on_a_side_with_no_native_mark_are_text() {
    assert!(!reads_end_marks_as_letters("total cd", "*** total"));
    assert!(!reads_end_marks_as_letters("ab total cd", "*** total"));
    assert!(reads_end_marks_as_letters("ab total", "*** total"));
}

/// A run of marks read as fewer than half its length is no read of the run.
#[test]
fn bandmarks_letters_that_cover_less_than_half_the_run_are_text() {
    assert!(!reads_end_marks_as_letters("ab total", "******** total"));
    assert!(reads_end_marks_as_letters("abcd total", "******** total"));
}
