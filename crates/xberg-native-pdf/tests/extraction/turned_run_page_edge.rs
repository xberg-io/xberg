//! A line turned off the upright that is drawn piece by piece across the edge of the page keeps the
//! pieces that lie on the page and drops the pieces that lie off it, as each piece does drawn alone.
//!
//! The pieces of a turned line fold into one span that starts where its first piece starts. The
//! off-page test reads each span's box from that start, so a line whose first piece starts below
//! the page lost every piece after it, and a line whose last piece starts beyond the far edge kept
//! that piece. The test now judges each piece before the fold. Courier at 9 pt advances 5.4 pt per
//! glyph, so every piece starts exactly at the pen the piece before it left. ~keep

use crate::common;
use common::build_pdf_from_objects;

use xberg_native_pdf::document::{PdfDocument, ReadingOrder};

const SIZE: f32 = 9.0;
const ADVANCE: f32 = 0.6 * SIZE;
const PAGE_WIDTH: f32 = 612.0;
const PAGE_HEIGHT: f32 = 792.0;
/// One line in five pieces: a blank piece sits between each pair of words, as a producer that
/// positions every run of a footer or a margin note draws it.
const PIECES: [&str; 5] = ["Quvel Darno", "  ", "Tesk Abrol", "  ", "Lomer Vistra"];
const LABEL: &str = "Vistrafen";

fn pdf(operators: &str) -> Vec<u8> {
    let content = format!("BT\n{operators}\nET");
    build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_WIDTH} {PAGE_HEIGHT}] \
                 /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>"
            ),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (5, "<< /Type /Font /Subtype /Type1 /BaseFont /Courier >>".to_string()),
    ])
}

/// One text matrix and one show for each of `units`, each at the pen the unit before it left, along
/// the line that starts at `(x, y)` and turns `degrees`.
fn drawn(units: &[String], x: f32, y: f32, degrees: f32) -> String {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let mut pen = 0.0;
    let mut operators = format!("/F1 {SIZE} Tf\n");
    for unit in units {
        operators.push_str(&format!(
            "{cos:.5} {sin:.5} {:.5} {cos:.5} {:.3} {:.3} Tm ({unit}) Tj\n",
            -sin,
            x + cos * pen,
            y + sin * pen
        ));
        pen += ADVANCE * unit.chars().count() as f32;
    }
    operators
}

fn pieces() -> Vec<String> {
    PIECES.iter().map(|piece| (*piece).to_string()).collect()
}

fn glyphs(word: &str) -> Vec<String> {
    word.chars().map(String::from).collect()
}

/// The page's text as every way a caller reads the spans of a page returns it, one string each.
fn readings(operators: &str) -> Vec<(&'static str, String)> {
    let doc = PdfDocument::from_bytes(pdf(operators)).expect("the fixture opens");
    let join = |spans: Vec<xberg_native_pdf::layout::TextSpan>| {
        spans
            .iter()
            .map(|span| span.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    vec![
        ("extract_spans", join(doc.extract_spans(0).expect("spans"))),
        (
            "extract_spans_with_reading_order",
            join(
                doc.extract_spans_with_reading_order(0, ReadingOrder::TopToBottom)
                    .expect("ordered spans"),
            ),
        ),
    ]
}

fn assert_reads(operators: &str, kept: &[&str], dropped: &[&str]) {
    for (reader, text) in readings(operators) {
        for piece in kept {
            assert!(text.contains(piece), "{reader}: {piece:?} is not read in {text:?}");
        }
        for piece in dropped {
            assert!(!text.contains(piece), "{reader}: {piece:?} is read in {text:?}");
        }
    }
}

#[test]
fn turned_run_starting_off_the_page_keeps_its_on_page_pieces() {
    // The first piece starts 30 pt below the page and ends on it; the other pieces lie on it.
    let operators = drawn(&pieces(), 300.0, -30.0, 90.0);
    assert_reads(&operators, &["Tesk Abrol", "Lomer Vistra"], &[]);
}

#[test]
fn turned_run_with_its_first_piece_off_the_page_keeps_the_rest() {
    // The first piece ends 5 pt below the page.
    let start = -(PIECES[0].len() as f32 * ADVANCE + 5.0);
    let operators = drawn(&pieces(), 300.0, start, 90.0);
    assert_reads(&operators, &["Tesk Abrol", "Lomer Vistra"], &["Quvel", "Darno"]);
}

#[test]
fn turned_run_ending_off_the_page_drops_its_off_page_piece() {
    // The last piece starts 5 pt beyond the top edge.
    let before_last: usize = PIECES[..4].iter().map(|piece| piece.len()).sum();
    let start = PAGE_HEIGHT + 5.0 - before_last as f32 * ADVANCE;
    let operators = drawn(&pieces(), 300.0, start, 90.0);
    assert_reads(&operators, &["Quvel Darno", "Tesk Abrol"], &["Lomer", "Vistra"]);
}

#[test]
fn turned_run_ending_below_the_page_drops_its_off_page_piece() {
    // Drawn downward, the last piece starts 5 pt below the bottom edge. Its own-frame box reaches up
    // into the page, but its page extent lies below it.
    let before_last: usize = PIECES[..4].iter().map(|piece| piece.len()).sum();
    let start = -5.0 + before_last as f32 * ADVANCE;
    let operators = drawn(&pieces(), 300.0, start, 270.0);
    assert_reads(&operators, &["Quvel Darno", "Tesk Abrol"], &["Lomer", "Vistra"]);
}

#[test]
fn glyph_label_crossing_the_page_edge_keeps_only_its_on_page_glyphs() {
    // One show per glyph, each 5.4 pt long, the first at 30 pt below the page. The first five glyphs
    // lie below the page or across its edge, the last three on it.
    let operators = drawn(&glyphs(LABEL), 300.0, -30.0, 90.0);
    assert_reads(&operators, &["fen"], &["Vis"]);
}

#[test]
fn turned_run_inside_the_page_still_folds() {
    let operators = drawn(&pieces(), 300.0, 100.0, 90.0);
    assert_reads(&operators, &["Quvel Darno", "Tesk Abrol", "Lomer Vistra"], &[]);
    let operators = drawn(&glyphs(LABEL), 300.0, 100.0, 90.0);
    assert_reads(&operators, &[LABEL], &[]);
}

#[test]
fn upright_line_crossing_the_page_edge_keeps_every_piece() {
    // An upright line folds into one span whose box holds every piece, so the page keeps the
    // whole line; the turned-run verdict does not reach it.
    let operators = drawn(&pieces(), -30.0, 400.0, 0.0);
    assert_reads(&operators, &["Quvel Darno", "Tesk Abrol", "Lomer Vistra"], &[]);
}
