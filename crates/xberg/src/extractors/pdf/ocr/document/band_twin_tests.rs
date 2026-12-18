//! The box rule for the twin of a framed native row on a margin-only page. A native row is set glyph by glyph
//! on one line; the OCR line holds the words of the read with a box for each. The marks of the native row
//! are `*`, `-`, `[` and `]`. Each negative case is a real word that exactly one clause of the rule keeps.

use super::band_twin::{
    BandGeometry, BandWord, NativeGlyph, NativeLine, reads_end_marks_as_letters, unrotated_word_lines,
};
use super::{PlainOcrRows, band_lines_to_put_first, text_with_layer_first};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement, OcrWordBox, OcrWordLine};

const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";

/// The advance of one character and of one space, as fractions of the page width.
const CHAR: f32 = 0.006;
const SPACE: f32 = 0.003;
/// The line of the native row: its bottom and top edge, counted from the bottom of the page.
const BOTTOM: f32 = 0.90;
const TOP: f32 = 0.912;

/// A native row set from `left`: one glyph for each character but a space.
fn native(text: &str, left: f32) -> Vec<NativeGlyph> {
    let mut x = left;
    let mut glyphs = Vec::new();
    for ch in text.chars() {
        let advance = if ch == ' ' { SPACE } else { CHAR };
        if ch != ' ' {
            glyphs.push(NativeGlyph {
                ch,
                x0: x,
                x1: x + advance,
                y0: BOTTOM,
                y1: TOP,
            });
        }
        x += advance;
    }
    glyphs
}

/// The extent of the glyphs of one run, `(x0, x1)`.
fn extent(glyphs: &[NativeGlyph]) -> (f32, f32) {
    (glyphs[0].x0, glyphs[glyphs.len() - 1].x1)
}

/// A word of the read with its box, `y` counted from the bottom of the page like the native glyphs.
fn word(text: &str, x0: f32, x1: f32, y0: f32, y1: f32) -> (String, [f32; 4]) {
    (text.to_string(), [x0, 1.0 - y1, x1, 1.0 - y0])
}

/// `texts` as words that share the span `(x0, x1)` evenly, on the line of the native row.
fn across(texts: &[&str], (x0, x1): (f32, f32)) -> Vec<(String, [f32; 4])> {
    let slice = (x1 - x0) / texts.len() as f32;
    texts
        .iter()
        .enumerate()
        .map(|(at, text)| {
            let left = x0 + slice * at as f32;
            word(text, left, left + slice * 0.9, BOTTOM, TOP)
        })
        .collect()
}

/// The document of a read: one element for each line, with the words of the line, and the body.
fn read_document(lines: &[Vec<(String, [f32; 4])>]) -> (InternalDocument, String) {
    let mut doc = InternalDocument::new("pdf");
    let mut text = Vec::new();
    for words in lines {
        let line = words
            .iter()
            .map(|(text, _)| text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let mut element = InternalElement::text(ElementKind::Paragraph, &line, 0);
        element.page = Some(1);
        doc.ocr_word_lines.push(OcrWordLine {
            page: Some(1),
            words: words
                .iter()
                .map(|(text, bounds)| OcrWordBox {
                    text: text.as_str().into(),
                    bounds: *bounds,
                })
                .collect(),
        });
        doc.push_element(element);
        text.push(line);
    }
    text.push(BODY.to_string());
    (doc, text.join("\n"))
}

/// The page text of the band pass for the native row `glyphs` (text `layer`) and the OCR line `words`.
fn page_text(layer: &str, glyphs: Vec<NativeGlyph>, words: Vec<(String, [f32; 4])>) -> String {
    let (doc, read) = read_document(&[words]);
    let geometry = BandGeometry::new(NativeLine::rows_of(glyphs), Some(&doc), None);
    let first = band_lines_to_put_first(layer, &read, PlainOcrRows::every(), Some(&geometry));
    first.map_or_else(|| read.clone(), |first| text_with_layer_first(&read, &first))
}

/// The words of a framed native row `text` on its line, and the extent of its head marks and tail marks.
struct Frame {
    glyphs: Vec<NativeGlyph>,
    head: (f32, f32),
    tail: (f32, f32),
    /// The words of the core with their boxes.
    core: Vec<(String, [f32; 4])>,
}

fn frame(marks: usize, core: &str, left: f32) -> Frame {
    let stars = "*".repeat(marks);
    let text = format!("{stars} {core} {stars}");
    let glyphs = native(&text, left);
    let head = extent(&glyphs[..marks]);
    let tail = extent(&glyphs[glyphs.len() - marks..]);
    let mut core_words = Vec::new();
    let mut x = left + marks as f32 * CHAR + SPACE;
    for token in core.split(' ') {
        let width = token.chars().count() as f32 * CHAR;
        core_words.push(word(token, x, x + width, BOTTOM, TOP));
        x += width + SPACE;
    }
    Frame {
        glyphs,
        head,
        tail,
        core: core_words,
    }
}

/// The header of a macOS read: letters for its marks at both ends, and "ofa" for "of a".
#[test]
fn dt_twin_tip_a_framed_header_read_with_letters_for_its_marks_prints_once() {
    let frame = frame(25, "Running header of a sample page", 0.1);
    let layer: String = format!("{0} Running header of a sample page {0}", "*".repeat(25));
    let mut words = across(&["AERIS", "IISA", "IOI", "IONO", "TE"], frame.head);
    // The core as read: "of a" is one word.
    let core_left = frame.core[0].1[0];
    let core_right = frame.core[frame.core.len() - 1].1[2];
    words.extend(across(
        &["Running", "header", "ofa", "sample", "page"],
        (core_left, core_right),
    ));
    words.extend(across(&["FAIR", "IIIIOIIIIIO", "IOI", "IO", "IO", "ION"], frame.tail));
    let text = page_text(&layer, frame.glyphs, words);
    assert_eq!(text.matches("sample page").count(), 1, "{text:?}");
}

/// A real word before a framed header lies left of the marks: it stays.
#[test]
fn dt_twin_tip_a_real_word_before_a_framed_header_stays() {
    let frame = frame(5, "Quarterly Summary", 0.2);
    let mut words = vec![word("Smith", 0.1, 0.1 + 5.0 * CHAR, BOTTOM, TOP)];
    words.extend(frame.core.clone());
    let text = page_text("***** Quarterly Summary *****", frame.glyphs, words);
    assert!(text.contains("Smith"), "{text:?}");
}

/// Real words around a framed name lie outside its marks: both stay.
#[test]
fn dt_twin_tip_real_words_around_a_framed_name_stay() {
    let frame = frame(3, "Smith", 0.2);
    let mut words = vec![word("Dr", 0.15, 0.15 + 2.0 * CHAR, BOTTOM, TOP)];
    words.extend(frame.core.clone());
    let right = frame.tail.1 + SPACE;
    words.push(word("Jr", right, right + 2.0 * CHAR, BOTTOM, TOP));
    let text = page_text("*** Smith ***", frame.glyphs, words);
    assert!(text.contains("Dr Smith Jr"), "{text:?}");
}

/// The overlap clause: a word of the line above, over the head marks, is a real word.
#[test]
fn boxrule_overlap_a_word_of_the_line_above_over_the_head_marks_stays() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.head;
    let mid = (x0 + x1) / 2.0;
    let mut words = vec![word(
        "Smith",
        mid - 2.5 * CHAR,
        mid + 2.5 * CHAR,
        BOTTOM + 0.0096,
        TOP + 0.0096,
    )];
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert!(text.contains("Smith"), "{text:?}");
}

/// The inside clause: a word that reaches out of the head marks, read as one word with them, is real text.
#[test]
fn boxrule_inside_a_word_that_reaches_out_of_the_mark_run_stays() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.head;
    let mut words = vec![word("SmithIIIIIIII", x0 - 5.0 * CHAR, x1, BOTTOM, TOP)];
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert!(text.contains("Smith"), "{text:?}");
}

/// The coverage clause: a name inked in the empty space between two bracket marks is real text. The row is a
/// frame (empty fields at both ends), and the name covers most of its field, so only this clause keeps it.
#[test]
fn boxrule_coverage_a_name_between_two_bracket_marks_stays() {
    let field = format!("[{0}] Approved [{0}]", " ".repeat(14));
    let glyphs = native(&field, 0.1);
    let (open, close) = (glyphs[0].clone(), glyphs[1].clone());
    let mut words = vec![word(
        "Smith",
        open.x1 + 2.0 * SPACE,
        open.x1 + 2.0 * SPACE + 5.0 * CHAR,
        BOTTOM,
        TOP,
    )];
    assert!(words[0].1[2] < close.x0, "the name lies between the brackets");
    let approved = glyphs[2].x0;
    words.push(word("Approved", approved, approved + 8.0 * CHAR, BOTTOM, TOP));
    let text = page_text(&field, glyphs, words);
    assert!(text.contains("Smith"), "{text:?}");
}

/// The share of coverage: a name that ends on the closing bracket of its field has a part of its width over the
/// mark, less than half. Only the coverage share keeps it.
#[test]
fn boxrule_coverage_share_a_name_that_ends_on_a_bracket_stays() {
    let field = format!("[{0}] Approved [{0}]", " ".repeat(6));
    let glyphs = native(&field, 0.1);
    let close = glyphs[1].clone();
    let mut words = vec![word("Anna", close.x1 - 4.0 * CHAR, close.x1, BOTTOM, TOP)];
    let approved = glyphs[2].x0;
    words.push(word("Approved", approved, approved + 8.0 * CHAR, BOTTOM, TOP));
    let text = page_text(&field, glyphs, words);
    assert!(text.contains("Anna"), "{text:?}");
}

/// The text gate: a number printed over a rule is content, not a letter read of a mark.
#[test]
fn boxrule_textgate_a_number_over_the_rule_stays() {
    let ruled = "-".repeat(16);
    let layer = format!("{ruled} Report {ruled}");
    let glyphs = native(&layer, 0.1);
    let head = extent(&glyphs[..16]);
    let mut words = across(&["2024202420242024"], head);
    let report = glyphs[16].x0;
    words.push(word("Report", report, report + 6.0 * CHAR, BOTTOM, TOP));
    let text = page_text(&layer, glyphs, words);
    assert!(text.contains("2024202420242024"), "{text:?}");
}

/// The line clause: a word of letters that spans the run of marks but sits on another line, or shares less
/// than half of the height of the row, is a real word of its own line.
#[test]
fn boxrule_line_a_word_that_spans_the_rule_on_another_line_stays() {
    for (bottom, top) in [(TOP + 0.001, TOP + 0.013), (TOP - 0.0036, TOP + 0.0084)] {
        let ruled = "-".repeat(16);
        let layer = format!("{ruled} Report {ruled}");
        let glyphs = native(&layer, 0.1);
        let head = extent(&glyphs[..16]);
        let mut words = vec![word("Signatories", head.0, head.1, bottom, top)];
        let report = glyphs[16].x0;
        words.push(word("Report", report, report + 6.0 * CHAR, BOTTOM, TOP));
        let text = page_text(&layer, glyphs, words);
        assert!(text.contains("Signatories"), "{bottom} {text:?}");
    }
}

/// The run clause counts the part of a word that lies over the run: a word that starts half a mark before
/// the run and covers just under its share of it does not pair.
#[test]
fn boxrule_run_a_word_counts_only_the_part_over_the_run() {
    let frame = frame(16, "Report", 0.1);
    let (x0, x1) = frame.head;
    let left = x0 - 0.49 * CHAR;
    let right = x0 + 0.58 * (x1 - x0);
    let mut words = vec![word("Signatories", left, right, BOTTOM, TOP)];
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(16)), frame.glyphs, words);
    assert!(text.contains("Signatories"), "{text:?}");
}

/// The positive control of the clause cases: the rule pairs a rule of dashes read as letters.
#[test]
fn boxrule_a_rule_of_dashes_read_as_letters_pairs() {
    let ruled = "-".repeat(16);
    let layer = format!("{ruled} Report {ruled}");
    let glyphs = native(&layer, 0.1);
    let head = extent(&glyphs[..16]);
    let mut words = across(&["IIIIIIIIIII"], head);
    let report = glyphs[16].x0;
    words.push(word("Report", report, report + 6.0 * CHAR, BOTTOM, TOP));
    let text = page_text(&layer, glyphs, words);
    assert_eq!(text.matches("Report").count(), 1, "{text:?}");
}

/// The run clause: a word of letters over a part of the mark run of a frame is a real word. The marks of its
/// run that the word leaves bare show that the read did not spell them as letters.
#[test]
fn boxrule_run_a_word_over_a_part_of_the_mark_run_stays() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.head;
    let mid = (x0 + x1) / 2.0;
    let mut words = vec![word("Smith", mid - 2.5 * CHAR, mid + 2.5 * CHAR, BOTTOM, TOP)];
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert!(text.contains("Smith"), "{text:?}");
}

/// The run clause on both sides at once: the extra words of a side are summed, so the letters of a read that
/// spell the run in two words still pair, and a second word that only repeats the first adds nothing.
#[test]
fn boxrule_run_the_words_of_one_side_cover_the_run_together() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.head;
    let mid = (x0 + x1) / 2.0;
    let read = |head: Vec<(String, [f32; 4])>| {
        let mut words = head;
        words.extend(frame.core.clone());
        page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs.clone(), words)
    };
    let two = read(vec![
        word("ab", x0, mid, BOTTOM, TOP),
        word("cd", mid + 0.1 * CHAR, x1, BOTTOM, TOP),
    ]);
    assert_eq!(two.matches("Report").count(), 1, "{two:?}");
    let twice = read(vec![
        word("ab", x0, x0 + 5.0 * CHAR, BOTTOM, TOP),
        word("cd", x0, x0 + 5.0 * CHAR, BOTTOM, TOP),
    ]);
    assert!(twice.contains("ab cd"), "{twice:?}");
}

/// The frame clause, with the control of the form rows: a label before a rule has marks at one end, so the word
/// that fills the rule is no read of marks. The words cover the whole rule, so only this clause keeps them.
#[test]
fn boxrule_frame_a_word_written_on_the_rule_after_a_label_stays() {
    let rule = "_".repeat(12);
    for (label, written) in [
        ("Signature:", "Smith"),
        ("Name:", "Ann Lee"),
        ("Initials", "JS"),
        ("Approved by", "Jones"),
        ("Reviewed by:", "Madam Chair"),
    ] {
        let layer = format!("{label} {rule}");
        let glyphs = native(&layer, 0.1);
        let rule_run = extent(&glyphs[glyphs.len() - 12..]);
        let mut words = vec![word(label, 0.1, 0.1 + label.len() as f32 * CHAR, BOTTOM, TOP)];
        words.extend(across(&written.split(' ').collect::<Vec<_>>(), rule_run));
        let text = page_text(&layer, glyphs, words);
        assert!(text.contains(written), "{label} {written}: {text:?}");
    }
}

/// The control of the frame clause: the same boxes pair when the row has marks at both ends.
#[test]
fn boxrule_frame_the_rule_of_a_frame_read_as_letters_still_pairs() {
    let frame = frame(12, "Report", 0.1);
    let mut words = across(&["Smith"], frame.head);
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert_eq!(text.matches("Report").count(), 1, "{text:?}");
}

/// The tail side of the rule: a real word after the frame, with nothing extra before it, stays.
#[test]
fn boxrule_tail_a_real_word_after_a_framed_header_stays() {
    let frame = frame(5, "Quarterly Summary", 0.2);
    let mut words = frame.core.clone();
    let right = frame.tail.1 + SPACE;
    words.push(word("Jones", right, right + 5.0 * CHAR, BOTTOM, TOP));
    let text = page_text("***** Quarterly Summary *****", frame.glyphs, words);
    assert!(text.contains("Jones"), "{text:?}");
}

/// The right bound of the run: a word that reaches out of the tail marks, read as one word with them, stays.
#[test]
fn boxrule_inside_right_a_word_that_reaches_out_of_the_tail_run_stays() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.tail;
    let mut words = frame.core.clone();
    words.push(word("IIIIIIIISmith", x0, x1 + 5.0 * CHAR, BOTTOM, TOP));
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert!(text.contains("Smith"), "{text:?}");
}

/// A word with no width has no position: it is no read of marks, even among words that cover the run.
#[test]
fn boxrule_a_word_with_no_width_is_no_read_of_marks() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.head;
    let mid = (x0 + x1) / 2.0;
    let mut words = vec![
        word("ab", mid, mid, BOTTOM, TOP),
        word("IIIIIIIIIII", x0, x1, BOTTOM, TOP),
    ];
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert!(text.contains("ab"), "{text:?}");
}

/// A read with exactly the letters of the native row has no extra letter, so it is no read of marks.
#[test]
fn boxrule_a_read_with_no_extra_letter_is_no_read_of_marks() {
    let frame = frame(12, "Report", 0.1);
    let words: Vec<BandWord> = frame.core.iter().map(band_word).collect();
    assert!(!reads_end_marks_as_letters(&words, &frame.glyphs));
}

/// The end marks are those before the first and after the last letter: an extra word that spans the whole row,
/// letters and marks, is over no run of marks.
#[test]
fn boxrule_the_marks_of_a_side_are_its_end_marks_only() {
    let frame = frame(12, "Report", 0.1);
    let (left, right) = extent(&frame.glyphs);
    let mut words = vec![band_word(&word("ab", left, right, BOTTOM, TOP))];
    words.extend(frame.core.iter().map(band_word));
    assert!(!reads_end_marks_as_letters(&words, &frame.glyphs));
}

/// The boxes of the read for one page: a line of another page gives no box.
#[test]
fn boxrule_the_geometry_of_a_page_holds_the_lines_of_that_page_only() {
    let (mut doc, _) = read_document(&[across(&["one"], (0.1, 0.2)), across(&["two"], (0.1, 0.2))]);
    doc.ocr_word_lines[0].page = Some(1);
    doc.ocr_word_lines[1].page = Some(2);
    let geometry = BandGeometry::new(Vec::new(), Some(&doc), Some(2));
    assert!(geometry.ocr_words(&super::line_key("one")).is_none());
    assert!(geometry.ocr_words(&super::line_key("two")).is_some());
    let all = BandGeometry::new(Vec::new(), Some(&doc), None);
    assert!(all.ocr_words(&super::line_key("one")).is_some());
}

fn band_word((text, [left, top, right, bottom]): &(String, [f32; 4])) -> BandWord {
    BandWord {
        text: text.as_str().into(),
        x0: *left,
        x1: *right,
        y0: 1.0 - bottom,
        y1: 1.0 - top,
    }
}

/// A glyph of a native line, `x` and `y` from the bottom left of the page.
fn glyph(ch: char, x0: f32, y0: f32, y1: f32) -> NativeGlyph {
    NativeGlyph {
        ch,
        x0,
        x1: x0 + CHAR,
        y0,
        y1,
    }
}

/// The rows of a page: a glyph left of the one before it starts a row, and so does a glyph that shares less
/// than half of the height of the row.
#[test]
fn a_native_row_ends_at_a_glyph_to_its_left() {
    let rows = NativeLine::rows_of(vec![
        glyph('a', 0.5, BOTTOM, TOP),
        glyph('b', 0.5 + CHAR, BOTTOM, TOP),
        glyph('c', 0.1, BOTTOM, TOP),
    ]);
    assert_eq!(
        rows.iter().map(|row| row.evidence.as_str()).collect::<Vec<_>>(),
        ["ab", "c"]
    );
}

#[test]
fn a_native_row_ends_at_a_glyph_that_shares_less_than_half_of_its_height() {
    let height = TOP - BOTTOM;
    let rows = NativeLine::rows_of(vec![
        glyph('a', 0.1, BOTTOM, TOP),
        glyph('b', 0.1 + CHAR, BOTTOM + 0.6 * height, TOP + 0.6 * height),
        glyph('c', 0.1 + 2.0 * CHAR, BOTTOM + 0.4 * height, TOP + 0.4 * height),
    ]);
    assert_eq!(
        rows.iter().map(|row| row.evidence.as_str()).collect::<Vec<_>>(),
        ["a", "bc"]
    );
}

/// A space has no glyph of a native row, and the others give fractions of the page.
#[test]
fn a_page_character_gives_its_box_as_fractions_of_the_page() {
    let space = NativeGlyph::of_page_char(' ', (10.0, 20.0, 3.0, 8.0), (100.0, 200.0));
    assert_eq!(space, None);
    let star = NativeGlyph::of_page_char('*', (10.0, 20.0, 5.0, 10.0), (100.0, 200.0));
    assert_eq!(
        star,
        Some(NativeGlyph {
            ch: '*',
            x0: 0.1,
            x1: 0.15,
            y0: 0.1,
            y1: 0.15
        })
    );
}

/// A table row of the read is no plain row: no pass that lets an OCR row leave takes it, so the box rule pairs
/// no table row, and the native row and the table row both stay.
#[test]
fn boxrule_a_table_row_of_the_read_is_not_paired() {
    let frame = frame(12, "Report", 0.1);
    let mut words = vec![word("|", 0.05, 0.051, BOTTOM, TOP)];
    words.extend(across(&["ab"], frame.head));
    words.extend(frame.core.clone());
    words.extend(across(&["cd"], frame.tail));
    words.push(word("|", 0.95, 0.951, BOTTOM, TOP));
    let layer = format!("{0} Report {0}", "*".repeat(12));
    let (doc, read) = read_document(&[words]);
    let geometry = BandGeometry::new(NativeLine::rows_of(frame.glyphs), Some(&doc), None);
    let plain = super::PlainOcrRows::of_page(Some(&doc), None);
    let first = band_lines_to_put_first(&layer, &read, plain, Some(&geometry));
    let text = first.map_or_else(|| read.clone(), |first| text_with_layer_first(&read, &first));
    assert_eq!(text.matches("Report").count(), 2, "{text:?}");
}

/// A read with no word boxes, or boxes that do not spell the line, pairs no framed row: both rows print.
#[test]
fn boxrule_a_read_with_no_boxes_pairs_no_framed_row() {
    let frame = frame(12, "Report", 0.1);
    let layer = format!("{0} Report {0}", "*".repeat(12));
    let read = format!("ab Report cd\n{BODY}");
    let geometry = BandGeometry::new(NativeLine::rows_of(frame.glyphs.clone()), None, None);
    let first = band_lines_to_put_first(&layer, &read, PlainOcrRows::every(), Some(&geometry))
        .expect("the native row goes first");
    let text = text_with_layer_first(&read, &first);
    assert_eq!(text.matches("Report").count(), 2, "{text:?}");
    let alone = band_lines_to_put_first(&layer, &read, PlainOcrRows::every(), None).expect("the native row goes first");
    assert_eq!(text_with_layer_first(&read, &alone), text);
}

/// The text gate on words: the native letters stay whole in the read, and no word holds an extra letter and a
/// native one. The control is the same boxes with the word break at the border.
#[test]
fn boxrule_no_word_straddles_the_border_of_the_native_letters() {
    let frame = frame(12, "Report", 0.1);
    let band = |texts: &[&str], (x0, x1): (f32, f32)| -> Vec<super::band_twin::BandWord> {
        across(texts, (x0, x1))
            .into_iter()
            .map(|(text, [left, top, right, bottom])| super::band_twin::BandWord {
                text: text.into(),
                x0: left,
                x1: right,
                y0: 1.0 - bottom,
                y1: 1.0 - top,
            })
            .collect()
    };
    let read = |head: &str, core: &str| {
        let mut words = band(&[head], frame.head);
        words.extend(band(&[core], (0.3, 0.35)));
        words.extend(band(&["cd"], frame.tail));
        words
    };
    assert!(reads_end_marks_as_letters(&read("ab", "Report"), &frame.glyphs));
    assert!(!reads_end_marks_as_letters(&read("abRe", "port"), &frame.glyphs));
}

/// A read that a backend rotated holds its boxes in the frame of the rotated image, so it gives the band pass
/// none. ~keep
#[test]
fn boxrule_a_read_rotated_by_its_backend_gives_no_word_boxes() {
    let (doc, _) = read_document(&[across(&["Title"], (0.1, 0.2))]);
    let mut metadata = crate::types::Metadata::default();
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_AUTO_ROTATED_METADATA_KEY),
        serde_json::Value::Bool(true),
    );
    metadata.additional.insert(
        std::borrow::Cow::Borrowed(crate::ocr_metadata_keys::OCR_ORIENTATION_DEGREES_METADATA_KEY),
        serde_json::json!(90),
    );

    assert!(unrotated_word_lines(&doc, &metadata, 3).is_empty());
}

/// A read with no rotation gives its lines to the band pass, keyed by the page of the run. ~keep
#[test]
fn boxrule_a_read_with_no_rotation_gives_its_word_boxes_on_the_page_of_the_run() {
    let (doc, _) = read_document(&[across(&["Title"], (0.1, 0.2))]);

    let lines = unrotated_word_lines(&doc, &crate::types::Metadata::default(), 3);

    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].page, Some(3));
    assert_eq!(&*lines[0].words[0].text, "Title");
}
