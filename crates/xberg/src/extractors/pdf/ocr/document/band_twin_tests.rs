//! The box rule for the twin of a framed native row on a margin-only page. A native row is set glyph by glyph
//! on one line; the OCR line holds the words of the read with a box for each. The marks of the native row
//! are `*`, `-`, `[` and `]`. Each negative case is a real word that exactly one clause of the rule keeps.

use super::band_twin::{BandGeometry, NativeGlyph, NativeLine, reads_end_marks_as_letters, unrotated_word_lines};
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

/// The coverage clause: a name inked in the empty space between two bracket marks is real text.
#[test]
fn boxrule_coverage_a_name_between_two_bracket_marks_stays() {
    let field = format!("[{}] Approved", " ".repeat(14));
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

/// The text gate: a number printed over a rule is content, not a letter read of a mark.
#[test]
fn boxrule_textgate_a_number_over_the_rule_stays() {
    let ruled = "-".repeat(16);
    let layer = format!("{ruled} Report {ruled}");
    let glyphs = native(&layer, 0.1);
    let head = extent(&glyphs[..16]);
    let mid = (head.0 + head.1) / 2.0;
    let mut words = vec![word("2024", mid - 2.0 * CHAR, mid + 2.0 * CHAR, BOTTOM, TOP)];
    let report = glyphs[16].x0;
    words.push(word("Report", report, report + 6.0 * CHAR, BOTTOM, TOP));
    let text = page_text(&layer, glyphs, words);
    assert!(text.contains("2024"), "{text:?}");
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

/// A limit, pinned as it is: a word of letters printed over the mark run on the same line is read as a
/// letter read of a mark. No clause can tell it from one, so the word is lost.
#[test]
fn boxrule_limit_a_word_of_letters_over_the_mark_run_on_the_same_line_is_lost() {
    let frame = frame(12, "Report", 0.1);
    let (x0, x1) = frame.head;
    let mid = (x0 + x1) / 2.0;
    let mut words = vec![word("Smith", mid - 2.5 * CHAR, mid + 2.5 * CHAR, BOTTOM, TOP)];
    words.extend(frame.core.clone());
    let text = page_text(&format!("{0} Report {0}", "*".repeat(12)), frame.glyphs, words);
    assert!(!text.contains("Smith"), "{text:?}");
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
