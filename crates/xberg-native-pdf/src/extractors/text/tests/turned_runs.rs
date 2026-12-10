//! A run of text drawn one glyph per show along a turned or bending baseline is read in its own
//! frame: its glyphs join into words as an upright run's glyphs do, whatever the angles of the other
//! runs on the page. Courier at 10 pt advances 6 pt per glyph, so each fixture places every glyph at
//! the pen the previous glyph left, as a producer that lays out from the font metrics does. ~keep

use super::super::*;
use super::extraction_and_rotation::create_test_font;

const SIZE: f32 = 10.0;
/// The advance of one Courier glyph at [`SIZE`].
const ADVANCE: f32 = 6.0;

fn extract(stream: &str) -> Vec<TextSpan> {
    let mut font = create_test_font();
    font.base_font = "Courier".to_string();
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    extractor
        .extract_text_spans(format!("BT /F1 {SIZE} Tf\n{stream}ET").as_bytes())
        .unwrap()
}

/// One show per glyph of `word` from `(x, y)`. The glyph at index `i` turns `angle(i)` degrees,
/// and the pen moves one advance along that angle, then `gap` points more after the glyph at
/// index `gap_after`. The matrix is printed to four digits and the position to two, as many
/// producers print them, so an abutting turned glyph lands a few thousandths off the pen.
fn glyph_run(word: &str, x: f32, y: f32, angle: impl Fn(usize) -> f32, gap: (usize, f32)) -> String {
    let (mut x, mut y) = (x, y);
    let mut stream = String::new();
    for (index, glyph) in word.chars().enumerate() {
        let (sin, cos) = angle(index).to_radians().sin_cos();
        stream.push_str(&format!(
            "{cos:.4} {sin:.4} {:.4} {cos:.4} {x:.2} {y:.2} Tm ({glyph}) Tj\n",
            -sin
        ));
        let step = ADVANCE + if index == gap.0 { gap.1 } else { 0.0 };
        x += step * cos;
        y += step * sin;
    }
    stream
}

fn straight(word: &str, x: f32, y: f32, degrees: f32) -> String {
    glyph_run(word, x, y, |_| degrees, (usize::MAX, 0.0))
}

fn texts(spans: &[TextSpan]) -> Vec<&str> {
    spans.iter().map(|span| span.text.trim()).collect()
}

fn span_reading<'a>(spans: &'a [TextSpan], text: &str) -> &'a TextSpan {
    spans
        .iter()
        .find(|span| span.text.trim() == text)
        .unwrap_or_else(|| panic!("no span reads {text:?}: {:?}", texts(spans)))
}

#[test]
fn label_turned_90_between_upright_rows_reads_as_one_word() {
    let stream = [
        straight("NORTHERN", 100.0, 640.0, 0.0),
        straight("VALRIDS", 300.0, 600.0, 90.0),
        straight("BARBARMONT", 250.0, 622.0, 0.0),
    ]
    .concat();
    let spans = extract(&stream);
    let label = span_reading(&spans, "VALRIDS");
    assert_eq!(label.rotation_degrees, 90.0);
    assert!(
        (label.bbox.x - 300.0).abs() < 0.01 && (label.bbox.y - 600.0).abs() < 0.01,
        "{label:?}"
    );
    assert!((label.bbox.width - 7.0 * ADVANCE).abs() < 0.01, "{label:?}");
    span_reading(&spans, "BARBARMONT");
    span_reading(&spans, "NORTHERN");
}

#[test]
fn label_turned_45_reads_as_one_word() {
    let stream = [
        straight("TONEWAY", 200.0, 400.0, 45.0),
        straight("UPRIGHT", 190.0, 420.0, 0.0),
    ]
    .concat();
    let spans = extract(&stream);
    assert_eq!(span_reading(&spans, "TONEWAY").rotation_degrees, 45.0);
    span_reading(&spans, "UPRIGHT");
}

#[test]
fn separate_placements_on_one_turned_baseline_never_join() {
    // An axis title and its tick label, or two labels: the glyph after the gap does not continue
    // the pen, so the run ends there, whatever the gap. A `Tm` that continues a fixed-pitch run
    // within half a cell joins it in the run buffer, upright as at -30 degrees; that is the run
    // buffer's rule, not the fold's, so -30 degrees starts at half a cell. ~keep
    let cases = [
        (90.0, 0.2),
        (90.0, 0.5),
        (90.0, 1.5),
        (90.0, 4.5),
        (180.0, 0.2),
        (180.0, 0.5),
        (180.0, 1.5),
    ];
    let tail = [(-30.0, 3.5), (-30.0, 4.5), (-30.0, 6.0), (180.0, 6.0)];
    for (degrees, gap) in cases.into_iter().chain(tail) {
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, gap)));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["MILL", "OLD"], "gap {gap}, {degrees} degrees");
    }
}

#[test]
fn a_glyph_that_starts_inside_the_pen_does_not_continue_it() {
    // The glyph after the overlap starts before the pen by more than the rounding of the matrix that
    // drew it, so it is a separate placement and the run ends there. The overlap is a signed gap: a
    // start before the pen is not a start at the pen. ~keep
    let cases = [
        (90.0, 0.15),
        (90.0, 0.3),
        (180.0, 0.15),
        (180.0, 0.3),
        (45.0, 0.15),
        (45.0, 0.3),
    ];
    for (degrees, overlap) in cases {
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, -overlap)));
        let mut read = texts(&spans);
        read.sort_unstable();
        assert_eq!(read, ["MILL", "OLD"], "overlap {overlap}, {degrees} degrees");
    }
}

#[test]
fn a_glyph_a_hair_off_the_pen_continues_it_at_the_pen() {
    // A glyph that starts within the pen tolerance of the previous glyph's end continues it, on either
    // side of the pen, and the word measures the advances of its glyphs, not the hair between them. ~keep
    let cases = [
        (90.0, -0.09),
        (90.0, -0.05),
        (90.0, 0.05),
        (90.0, 0.09),
        (180.0, -0.05),
        (180.0, 0.05),
        (45.0, -0.05),
        (45.0, 0.05),
    ];
    for (degrees, hair) in cases {
        let spans = extract(&glyph_run("OLDMILL", 300.0, 300.0, |_| degrees, (2, hair)));
        let word = span_reading(&spans, "OLDMILL");
        assert!(
            (word.bbox.width - 7.0 * ADVANCE).abs() < 0.01,
            "hair {hair}, {degrees} degrees: {word:?}"
        );
    }
}

#[test]
fn space_after_a_turned_label_stays_its_own_span() {
    // A tick label shown whole and a space shown at its pen: the space holds no glyph to order,
    // so the label and the space reach the page as they do without a run. ~keep
    let stream = "0 1 -1 0 300 300 Tm (TOP) Tj\n0 1 -1 0 300 318 Tm ( ) Tj\n";
    let spans = extract(stream);
    assert_eq!(
        texts(&spans).iter().filter(|text| !text.is_empty()).count(),
        1,
        "{spans:?}"
    );
    assert!(spans.iter().any(|span| span.text == "TOP"), "{:?}", texts(&spans));
}

#[test]
fn label_on_an_arc_through_upright_reads_as_one_word() {
    // Seven glyphs turn -18 to 18 degrees, 6 a glyph; the middle one is upright. ~keep
    let spans = extract(&glyph_run(
        "HILLTOP",
        200.0,
        500.0,
        |index| 6.0 * (index as f32 - 3.0),
        (usize::MAX, 0.0),
    ));
    let label = span_reading(&spans, "HILLTOP");
    assert!(
        (label.bbox.x - 200.0).abs() < 0.01 && (label.bbox.y - 500.0).abs() < 0.01,
        "{label:?}"
    );
}

#[test]
fn adjacent_lines_of_a_turned_table_stay_apart() {
    let stream = [straight("ROW", 300.0, 500.0, 90.0), straight("ROW", 312.0, 500.0, 90.0)].concat();
    let spans = extract(&stream);
    assert_eq!(texts(&spans), ["ROW", "ROW"], "{spans:?}");
}

#[test]
fn turned_label_drawn_backwards_is_not_joined() {
    // The second glyph is drawn behind the first, against the pen: no run, as on main. ~keep
    let stream = "0 1 -1 0 300 306 Tm (B) Tj\n0 1 -1 0 300 300 Tm (A) Tj\n";
    let spans = extract(stream);
    assert_eq!(spans.len(), 2, "{:?}", texts(&spans));
}

#[test]
fn upright_glyph_runs_are_untouched_by_a_turned_run() {
    let upright = straight("HARBOUR", 100.0, 700.0, 0.0);
    let alone = extract(&upright);
    let beside_turned = extract(&[upright.clone(), straight("SUMMIT", 400.0, 650.0, 90.0)].concat());
    let upright_spans: Vec<&TextSpan> = beside_turned
        .iter()
        .filter(|span| span.rotation_degrees == 0.0)
        .collect();
    assert_eq!(upright_spans.len(), alone.len());
    for (left, right) in upright_spans.iter().zip(&alone) {
        assert_eq!(left.text, right.text);
        assert_eq!(left.bbox, right.bbox);
    }
}

#[test]
fn glyph_at_the_pen_on_another_line_is_not_joined() {
    // B starts exactly where A leaves the pen along the baseline, but a full line to the side of it:
    // a pen continuation stays on one baseline, so two lines never join. ~keep
    let stream = "0 1 -1 0 300 300 Tm (A) Tj\n0 1 -1 0 312 306 Tm (B) Tj\n";
    let spans = extract(stream);
    let mut read = texts(&spans);
    read.sort_unstable();
    assert_eq!(read, ["A", "B"], "{spans:?}");
}
